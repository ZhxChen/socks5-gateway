package main

import (
	"context"
	"flag"
	"fmt"
	"log"
	"os/signal"
	"syscall"

	"socks5proxy/internal/app"
	"socks5proxy/internal/buildinfo"
)

func main() {
	configPath := flag.String("config", "configs/config.example.yaml", "path to config file")
	version := flag.Bool("version", false, "print version and commit")
	flag.Parse()
	if *version {
		fmt.Printf("socks5-gateway %s (%s)\n", buildinfo.Version, buildinfo.Commit)
		return
	}

	a, err := app.NewFromFile(*configPath)
	if err != nil {
		log.Fatalf("create app failed: %v", err)
	}

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	if err := a.Run(ctx); err != nil {
		log.Fatalf("app run failed: %v", err)
	}
}
