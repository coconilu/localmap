package main

import (
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

// tcpDynamicPortRange 读取 Windows IPv4 TCP 动态端口范围（Start Port / Number of Ports）。
// 仅按冒号右侧解析整数，避免受系统语言（英文/中文 netsh 输出）影响。
func tcpDynamicPortRange() (startPort, numPorts int, err error) {
	out, err := runHidden("netsh", "int", "ipv4", "show", "dynamicport", "tcp")
	if err != nil {
		return 0, 0, &CmdError{Cmd: "netsh show dynamicport", Out: out, Err: err}
	}
	var nums []int
	for _, line := range strings.Split(out, "\n") {
		_, rhs, ok := strings.Cut(line, ":")
		if !ok {
			continue
		}
		v, convErr := strconv.Atoi(strings.TrimSpace(rhs))
		if convErr == nil && v > 0 {
			nums = append(nums, v)
		}
	}
	if len(nums) < 2 {
		return 0, 0, fmt.Errorf("无法解析 netsh 动态端口输出: %s", strings.TrimSpace(out))
	}
	return nums[0], nums[1], nil
}

// writeAPIAddrFiles 将引擎实际监听的管理 API 地址写入指定文件（用于桌面壳动态发现）。
// 单个路径失败不致命（例如普通用户态无权覆写 SYSTEM 创建的 ProgramData 文件）。
func writeAPIAddrFiles(addr string, paths ...string) {
	seen := map[string]bool{}
	for _, p := range paths {
		if p == "" {
			continue
		}
		clean := filepath.Clean(p)
		key := strings.ToLower(clean)
		if seen[key] {
			continue
		}
		seen[key] = true
		if err := os.MkdirAll(filepath.Dir(clean), 0755); err != nil {
			continue
		}
		_ = os.WriteFile(clean, []byte(addr+"\n"), 0644)
	}
}

// cleanupAPIAddrFiles 退出时清理与本实例地址一致的 api.addr，避免误删新实例写入的地址。
func cleanupAPIAddrFiles(addr string, paths ...string) {
	for _, p := range paths {
		if p == "" {
			continue
		}
		raw, err := os.ReadFile(p)
		if err == nil && strings.TrimSpace(string(raw)) == addr {
			_ = os.Remove(p)
		}
	}
}
