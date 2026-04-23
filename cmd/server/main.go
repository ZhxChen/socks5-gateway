package main

import (
	"context"
	"flag"
	"log"
	"os/signal"
	"syscall"

	"socks5proxy/internal/app"
)

func main() {
	configPath := flag.String("config", "configs/config.example.yaml", "path to config file")
	flag.Parse()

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
