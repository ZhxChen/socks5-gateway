package adminapi

import (
	"bytes"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"path/filepath"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"golang.org/x/text/encoding/simplifiedchinese"
	"golang.org/x/text/encoding/unicode"
	"socks5proxy/internal/user"
)

const maxCSV = 2 << 20

var fields = []string{"username", "password", "note", "remaining_hours", "expires_at", "traffic_quota", "rate_limit_download", "rate_limit_upload", "time_window_template"}

func importTemplate(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, 405, "method_not_allowed", "method not allowed")
		return
	}
	w.Header().Set("Content-Type", "text/csv; charset=utf-8")
	w.Header().Set("Content-Disposition", `attachment; filename="users_import_template.csv"`)
	w.Write([]byte{0xef, 0xbb, 0xbf})
	writer := csv.NewWriter(w)
	writer.UseCRLF = true
	writer.WriteAll([][]string{fields, {"example_alice", "Pass123456", "示例用户-研发组（导入前可删除或勾选跳过示例行）", "5", "2026-12-31 23:59", "100GB", "2MB/s", "512KB/s", "工作日白天"}})
}

func decodeCSV(raw []byte) (string, string, error) {
	label := "UTF-8"
	var err error
	switch {
	case bytes.HasPrefix(raw, []byte{0xef, 0xbb, 0xbf}):
		raw = raw[3:]
		label = "UTF-8 BOM"
	case bytes.HasPrefix(raw, []byte{0xff, 0xfe}), bytes.HasPrefix(raw, []byte{0xfe, 0xff}), len(raw) >= 4 && (raw[0] == 0 && raw[2] == 0 || raw[1] == 0 && raw[3] == 0):
		order := unicode.LittleEndian
		label = "UTF-16LE"
		if raw[0] == 0xfe || raw[0] == 0 {
			order = unicode.BigEndian
			label = "UTF-16BE"
		}
		raw, err = unicode.UTF16(order, unicode.UseBOM).NewDecoder().Bytes(raw)
	case !utf8.Valid(raw):
		label = "GB18030/GBK"
		raw, err = simplifiedchinese.GB18030.NewDecoder().Bytes(raw)
	}
	if err != nil || !utf8.Valid(raw) || bytes.ContainsRune(raw, utf8.RuneError) || bytes.IndexByte(raw, 0) >= 0 {
		return "", "", errors.New("无法无损识别编码，请另存为 UTF-8 CSV")
	}
	return string(raw), label, nil
}

func quantity(text string, rate bool) (*int64, error) {
	if text == "" {
		return nil, nil
	}
	text = strings.ToUpper(strings.TrimSpace(text))
	if rate {
		text = strings.TrimSuffix(text, "/S")
	}
	factor := float64(1)
	for i, unit := range []string{"TB", "GB", "MB", "KB", "B"} {
		if strings.HasSuffix(text, unit) {
			factor = math.Pow(1024, float64(4-i))
			text = strings.TrimSpace(strings.TrimSuffix(text, unit))
			break
		}
	}
	n, err := strconv.ParseFloat(text, 64)
	n *= factor
	if err != nil || math.IsNaN(n) || n < 1 || n > float64(user.MaxValue) {
		return nil, errors.New("流量或速率无效")
	}
	value := int64(math.Round(n))
	return &value, nil
}

func csvControls(row map[string]string, windows map[string]int64) (user.Patch, error) {
	var p user.Patch
	if s := row["remaining_hours"]; s != "" {
		hours, err := strconv.ParseFloat(s, 64)
		if err != nil || math.IsNaN(hours) || hours < 0 || hours*3600 > float64(user.MaxValue) {
			return p, errors.New("剩余小时数无效")
		}
		n := int64(math.Round(hours * 3600))
		p.Duration = user.Change{Mode: "set", Value: &n}
	}
	if s := row["expires_at"]; s != "" {
		loc, _ := time.LoadLocation("Asia/Shanghai")
		at, err := time.ParseInLocation("2006-01-02 15:04", s, loc)
		if err != nil {
			at, err = time.Parse(time.RFC3339, s)
		}
		if err != nil {
			return p, errors.New("到期时间应为 YYYY-MM-DD HH:mm（北京时间）")
		}
		p.Expiry = user.Change{Mode: "set", At: &at}
	}
	quota, err := quantity(row["traffic_quota"], false)
	if err != nil {
		return p, err
	}
	if quota != nil {
		p.Quota = user.Change{Mode: "set", Value: quota}
	}
	down, err := quantity(row["rate_limit_download"], true)
	if err != nil {
		return p, err
	}
	up, err := quantity(row["rate_limit_upload"], true)
	if err != nil {
		return p, err
	}
	if down != nil || up != nil {
		p.Rate = user.Change{Mode: "set", Download: down, Upload: up}
	}
	if name := row["time_window_template"]; name != "" {
		id, ok := windows[name]
		if !ok {
			return p, errors.New("时间段模板不存在")
		}
		p.Window = user.Change{Mode: "set", Value: &id}
	}
	return p, nil
}

type importRow struct {
	Line     int    `json:"line"`
	Username string `json:"username"`
	Note     string `json:"note"`
	Status   string `json:"status"`
	Message  string `json:"message,omitempty"`
	password string
	patch    user.Patch
}

func parseRows(text string, skip bool, windows map[string]int64) ([]importRow, error) {
	reader := csv.NewReader(strings.NewReader(text))
	reader.FieldsPerRecord = -1
	header := []string(nil)
	allowed := map[string]bool{}
	for _, k := range fields {
		allowed[k] = true
	}
	var rows []importRow
	first := true
	for {
		record, err := reader.Read()
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, fmt.Errorf("CSV 引号或分隔符有误: %w", err)
		}
		line, _ := reader.FieldPos(0)
		if first {
			first = false
			names := make([]string, len(record))
			keys := map[string]bool{}
			for i, k := range record {
				names[i] = strings.ToLower(strings.TrimSpace(k))
				keys[names[i]] = true
			}
			if keys["username"] && keys["password"] {
				if len(keys) != len(names) {
					return nil, errors.New("表头重复")
				}
				for k := range keys {
					if !allowed[k] {
						return nil, errors.New("存在未知列，请使用下载模板")
					}
				}
				header = names
				continue
			}
			if len(record) > 3 {
				return nil, errors.New("多列 CSV 必须包含 username 和 password 表头")
			}
		}
		row := importRow{Line: line, Status: "ready"}
		names := header
		if names == nil && (len(record) == 2 || len(record) == 3) {
			names = fields[:len(record)]
		}
		if len(record) != len(names) {
			row.Status = "failed"
			row.Message = "列数不正确"
		} else {
			data := map[string]string{}
			for i, k := range names {
				if k == "password" {
					row.password = record[i]
				} else {
					data[k] = strings.TrimSpace(record[i])
				}
			}
			row.Username, row.Note = data["username"], data["note"]
			if skip && row.Username == "example_alice" {
				row.Status = "skipped"
			} else {
				row.patch, err = csvControls(data, windows)
				if err != nil {
					row.Status = "failed"
					row.Message = err.Error()
				}
			}
		}
		rows = append(rows, row)
	}
	if len(rows) == 0 {
		return nil, errors.New("CSV 没有数据行")
	}
	return rows, nil
}

func readCSV(w http.ResponseWriter, r *http.Request) ([]byte, bool, bool, error) {
	if strings.HasPrefix(r.Header.Get("Content-Type"), "application/json") {
		var req ImportUsersRequest
		err := decodeJSONBody(w, r, &req)
		return []byte(req.CSV), true, false, err
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxCSV+(64<<10))
	if err := r.ParseMultipartForm(maxCSV + (64 << 10)); err != nil {
		return nil, false, false, errors.New("请上传不超过 2 MB 的 CSV 文件")
	}
	files := r.MultipartForm.File["file"]
	if len(files) != 1 || len(r.MultipartForm.File) != 1 || !strings.EqualFold(filepath.Ext(files[0].Filename), ".csv") || files[0].Size > maxCSV {
		return nil, false, false, errors.New("仅允许单个不超过 2 MB 的 .csv 文件")
	}
	f, err := files[0].Open()
	if err != nil {
		return nil, false, false, err
	}
	defer f.Close()
	raw, err := io.ReadAll(f)
	return raw, r.FormValue("skip_example") != "false", r.FormValue("preview") == "true", err
}

func (h *BatchHandler) handleBatchImport(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, 405, "method_not_allowed", "method not allowed")
		return
	}
	raw, skip, preview, err := readCSV(w, r)
	if err != nil {
		writeError(w, 400, "invalid_upload", err.Error())
		return
	}
	text, label, err := decodeCSV(raw)
	if err != nil {
		writeError(w, 400, "invalid_csv", err.Error())
		return
	}
	templates, err := h.userService.Windows(r.Context())
	if err != nil {
		writeError(w, 500, "internal_error", "无法读取模板")
		return
	}
	windows := map[string]int64{}
	for _, t := range templates {
		windows[t.Name] = t.ID
	}
	rows, err := parseRows(text, skip, windows)
	if err != nil {
		writeError(w, 400, "invalid_csv", err.Error())
		return
	}
	seen := map[string]bool{}
	counts := map[string]int{}
	failures := []string{}
	for i := range rows {
		row := &rows[i]
		if r.Context().Err() != nil {
			return
		}
		if row.Status == "ready" {
			var problem error
			switch {
			case seen[row.Username]:
				problem = errors.New("文件内用户名重复")
			case preview:
				problem = h.userService.ValidateCreate(r.Context(), row.Username, row.password, row.patch)
			default:
				_, problem = h.userService.CreateControlled(r.Context(), row.Username, row.password, row.Note, row.patch)
				row.Status = "success"
			}
			if problem != nil {
				row.Status = "failed"
				row.Message = problem.Error()
			} else {
				seen[row.Username] = true
			}
		}
		if row.Status == "failed" {
			failures = append(failures, fmt.Sprintf("第 %d 行: %s", row.Line, row.Message))
		}
		counts[row.Status]++
	}
	writeSuccess(w, map[string]any{"encoding": label, "preview": preview, "rows": rows, "ready": counts["ready"], "success": counts["success"], "failed": counts["failed"], "skipped": counts["skipped"], "failed_details": failures})
}
