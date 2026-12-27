#!/usr/bin/env bash
# Only the publishing job has write permissions. Never replace a version on retry.
set -euo pipefail
die() { echo "::error::$*" >&2; exit 1; }

tag="v$VERSION"
image="ghcr.io/${GITHUB_REPOSITORY,,}"
ref="$image:$VERSION"
zip="socks5-client-$VERSION-windows-x64.zip"
[[ $GITHUB_REF == "refs/tags/$tag" && $(git rev-parse HEAD) == "$GITHUB_SHA" ]] || die 'Unexpected checkout'
[[ $(gh api "repos/$GITHUB_REPOSITORY/commits/$tag" --jq .sha) == "$GITHUB_SHA" ]] || die 'Tag moved'
work=$(mktemp -d "$RUNNER_TEMP/publish.XXXXXXXX")
verify_zip() (
    cd "$1"
    sha256sum "$zip" | cmp - SHA256SUMS
    unzip -tq "$zip"
    test "$(unzip -p "$zip" "${zip%.zip}/VERSION.txt" | tr -d '\r')" = "$(printf '%s\n%s' "$VERSION" "$GITHUB_SHA")"
)

verify_zip dist
gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" | jq -s 'add // []' > "$work/releases"
existing=$(jq -r --arg tag "$tag" '.[] | select(.tag_name == $tag) | if .draft then "draft" else "published" end' "$work/releases")
[[ $existing != *draft* ]] || die 'Review the existing release draft before retrying'

if ! docker buildx imagetools inspect "$ref" --raw > "$work/index" 2> "$work/error"; then
    cat "$work/error" >&2
    # Denied access and transient registry errors must never be treated as absence.
    grep -Eiq '(: not found$|manifest unknown)' "$work/error" || die 'Failed to query GHCR'
    [[ -z $existing ]] || die 'Published release has no matching image'
    docker buildx build --platform linux/amd64,linux/arm64 --provenance=false \
        --build-arg "VERSION=$VERSION" --build-arg "COMMIT=$GITHUB_SHA" \
        --label "org.opencontainers.image.source=$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" \
        --annotation "index:org.opencontainers.image.revision=$GITHUB_SHA" \
        --annotation "index:org.opencontainers.image.version=$VERSION" \
        --tag "$ref" --output type=registry,oci-mediatypes=true .
    docker buildx imagetools inspect "$ref" --raw > "$work/index"
fi
jq -e --arg sha "$GITHUB_SHA" --arg version "$VERSION" '
    .annotations["org.opencontainers.image.revision"] == $sha and
    .annotations["org.opencontainers.image.version"] == $version and
    ([.manifests[].platform | select(.os == "linux") | .architecture] | sort == ["amd64","arm64"])
' "$work/index" >/dev/null || die 'Existing image metadata or platforms do not match'
# Use the exact manifest that passed the checks, even if the registry tag moves.
digest="sha256:$(sha256sum "$work/index" | cut -d ' ' -f 1)"

# An older stable version may be released as a backport but must not replace latest.
flags=(--latest=false)
promote=false
if [[ $VERSION == *-* ]]; then
    flags+=(--prerelease)
else
    highest=$({
        echo "$tag"
        jq -r '.[] | select(.draft == false and .prerelease == false) | .tag_name' "$work/releases"
    } | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1)
    if [[ $highest == "$tag" ]]; then
        flags=(--latest)
        promote=true
    fi
fi

if [[ -z $existing ]]; then
    printf '服务端 Linux amd64 / arm64\n\n    docker pull %s\n\n镜像摘要 %s\n\nWindows 10/11 x64 下载 %s，校验 SHA256SUMS 后完整解压，运行 socks5-client-ui.exe。应用未签名，透明代理需要管理员权限。\n\n' \
        "$ref" "$digest" "$zip" > "$work/notes"
    gh release create "$tag" --verify-tag --title "socks5-gateway $tag" \
        --generate-notes --notes-file "$work/notes" "${flags[@]}" "dist/$zip" dist/SHA256SUMS
else
    gh release view "$tag" --json body --jq .body | grep -F "$digest" >/dev/null || die 'Release references another image'
    gh release download "$tag" --pattern "$zip" --pattern SHA256SUMS --dir "$work/published"
    verify_zip "$work/published"
fi
if [[ $promote == true ]]; then
    docker buildx imagetools create --tag "$image:latest" "$image@$digest"
fi
