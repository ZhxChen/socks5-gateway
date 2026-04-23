package web

import (
	"embed"
	"io/fs"
	"net/http"
)

//go:embed all:static
var staticFS embed.FS

// GetFileSystem 返回前端静态文件系统
func GetFileSystem() http.FileSystem {
	sub, _ := fs.Sub(staticFS, "static")
	return http.FS(sub)
}

// SPAHandler 创建 SPA fallback handler
// 已知文件直接返回，未知路径 fallback 到 index.html
func SPAHandler(fsys http.FileSystem) http.Handler {
	fileServer := http.FileServer(fsys)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		path := r.URL.Path
		if path == "/" {
			fileServer.ServeHTTP(w, r)
			return
		}
		// 尝试打开文件
		f, err := fsys.Open(path)
		if err != nil {
			// 文件不存在，返回 index.html（SPA fallback）
			r.URL.Path = "/"
			fileServer.ServeHTTP(w, r)
			return
		}
		f.Close()
		fileServer.ServeHTTP(w, r)
	})
}
