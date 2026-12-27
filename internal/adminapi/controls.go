package adminapi

import (
	"net/http"
	"strconv"
	"strings"

	"socks5proxy/internal/store"
	"socks5proxy/internal/user"
)

func (h *BatchHandler) controls(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, 405, "method_not_allowed", "method not allowed")
		return
	}
	var req struct {
		BatchUserIDsRequest
		Controls user.Patch `json:"controls"`
	}
	if decodeJSONBody(w, r, &req) != nil || len(req.UserIDs) == 0 || req.Controls == (user.Patch{}) {
		writeError(w, 400, "invalid_request", "需要用户和策略")
		return
	}
	if err := h.userService.BatchControls(r.Context(), req.UserIDs, req.Controls); err != nil {
		writeError(w, 400, "invalid_controls", err.Error())
		return
	}
	writeSuccess(w, map[string]int{"count": len(req.UserIDs)})
}

func (h *UserHandler) templates(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	path := strings.TrimPrefix(r.URL.Path, "/time-window-templates")
	var id int64
	if path != "" && path != "/" {
		var err error
		id, err = strconv.ParseInt(strings.TrimPrefix(path, "/"), 10, 64)
		if err != nil || id <= 0 {
			writeError(w, 400, "invalid_id", "无效模板编号")
			return
		}
	}
	if r.Method == http.MethodGet {
		if id == 0 {
			list, err := h.userService.Windows(ctx)
			if err != nil {
				writeError(w, 500, "internal_error", "无法加载时段模板")
				return
			}
			writeSuccess(w, list)
		} else {
			item, err := h.userService.Window(ctx, id)
			if err != nil {
				writeError(w, 404, "not_found", "模板不存在")
				return
			}
			writeSuccess(w, item)
		}
		return
	}
	remove := r.Method == http.MethodDelete
	if !(id == 0 && r.Method == http.MethodPost || id > 0 && (remove || r.Method == http.MethodPut || r.Method == http.MethodPatch)) {
		writeError(w, 405, "method_not_allowed", "method not allowed")
		return
	}
	var t store.Window
	if !remove && decodeJSONBody(w, r, &t) != nil {
		writeError(w, 400, "invalid_request", "无效模板")
		return
	}
	t.ID = id
	if err := h.userService.SaveWindow(ctx, &t, remove); err != nil {
		writeError(w, 400, "invalid_window", err.Error())
		return
	}
	if remove {
		writeNoContent(w)
		return
	}
	saved, err := h.userService.Window(ctx, t.ID)
	if err != nil {
		writeError(w, 500, "internal_error", "无法读取已保存模板")
		return
	}
	if id == 0 {
		writeCreated(w, saved)
	} else {
		writeSuccess(w, saved)
	}
}
