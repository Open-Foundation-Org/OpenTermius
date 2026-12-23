package main

import (
	"context"
	"log"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"sort"
	"strings"
	"syscall"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
	httpAdapter "github.com/opentermius/opentermius/internal/adapters/handler/http"
	"github.com/opentermius/opentermius/internal/adapters/mail"
	"github.com/opentermius/opentermius/internal/adapters/repository/postgres"
	"github.com/opentermius/opentermius/internal/usecase"
)

func main() {
	loadEnvFile(".env", "../.env")

	port := getEnv("SERVER_PORT", "8080")
	appEnv := strings.ToLower(strings.TrimSpace(getEnv("APP_ENV", getEnv("ENV", "development"))))
	isProd := appEnv == "production" || appEnv == "prod"
	dbURL := getEnv("DATABASE_URL", "postgres://postgres:postgres@localhost:5432/opentermius?sslmode=disable")
	const defaultJWTSecret = "super-secret-opentermius-key-32-chars-long!"
	jwtSecret := getEnv("JWT_SECRET", defaultJWTSecret)
	if jwtSecret == defaultJWTSecret {
		if isProd {
			log.Fatalf("SECURITY ERROR: JWT_SECRET must be set to a strong random value in production!")
		}
		log.Println("SECURITY WARNING: JWT_SECRET is using the default fallback value. Set a strong random JWT_SECRET in .env!")
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	log.Println("Starting OpenTermius Backend API...")

	// 1. Initialize PostgreSQL Connection Pool
	poolConfig, err := pgxpool.ParseConfig(dbURL)
	if err != nil {
		log.Fatalf("Invalid DATABASE_URL: %v", err)
	}
	poolConfig.MaxConns = 25
	poolConfig.MinConns = 5
	poolConfig.MaxConnLifetime = 5 * time.Minute

	// Connect with bounded timeout
	connectCtx, cancelConnect := context.WithTimeout(ctx, 5*time.Second)
	defer cancelConnect()

	pool, err := pgxpool.NewWithConfig(connectCtx, poolConfig)
	if err != nil {
		log.Printf("Warning: Failed to connect to database immediately (%v). Running in bootstrap mode.", err)
	} else if pingErr := pool.Ping(connectCtx); pingErr != nil {
		log.Printf("Warning: Database ping failed (%v). Running in bootstrap mode.", pingErr)
		pool.Close()
		pool = nil
	} else {
		defer pool.Close()
		log.Println("Database connection pool initialized.")
		runAutoMigrations(ctx, pool, "migrations", "../migrations")
	}

	// 2. Initialize Repositories (Outbound Adapters)
	appSecret := getEnv("APP_SECRET", jwtSecret)
	userRepo := postgres.NewUserRepository(pool)
	vaultRepo := postgres.NewVaultRepository(pool)
	smtpRepo := postgres.NewSMTPRepository(pool, appSecret)
	inviteRepo := postgres.NewInviteRepository(pool)

	// 3. Initialize UseCases (Application Business Rules)
	authUC := usecase.NewAuthUseCase(userRepo, jwtSecret, 24*time.Hour, 90*24*time.Hour)
	vaultUC := usecase.NewVaultUseCase(vaultRepo, userRepo)
	presenceUC := usecase.NewPresenceUseCase(vaultRepo, userRepo)
	smtpUC := usecase.NewSMTPUseCase(smtpRepo, inviteRepo, userRepo, authUC, mail.NewSMTPMailer())

	// 3b. Ensure Default Gateway Admin Account Exists
	if pool != nil {
		adminEmail := getEnv("DEFAULT_ADMIN_EMAIL", "admin@opentermius.local")
		const defaultAdminPass = "OpenTermius2026!"
		adminPass := getEnv("DEFAULT_ADMIN_PASSWORD", defaultAdminPass)
		if isProd && adminPass == defaultAdminPass {
			log.Fatalf("SECURITY ERROR: DEFAULT_ADMIN_PASSWORD must be overridden in production!")
		}
		adminName := getEnv("DEFAULT_ADMIN_NAME", "Gateway Admin")
		if _, _, _, err := authUC.Register(ctx, adminEmail, adminPass, adminName); err == nil {
			log.Printf("Seeded default Gateway Admin user: %s", adminEmail)
		}
		_ = authUC.EnsureAdminRole(ctx, adminEmail)
	}

	// 4. Initialize Handlers
	authHandler := httpAdapter.NewAuthHandler(authUC)
	vaultHandler := httpAdapter.NewVaultHandler(vaultUC)
	vaultHandler.SetEmailNotifier(func(toEmail, subject, body string) {
		notifyCtx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		_ = smtpUC.SendNotification(notifyCtx, toEmail, subject, body)
	})
	collabHandler := httpAdapter.NewCollabHandler(presenceUC, authUC)
	smtpHandler := httpAdapter.NewSMTPHandler(smtpUC)

	// 5. Initialize Router
	router := httpAdapter.NewRouter(authUC, authHandler, vaultHandler, collabHandler, smtpHandler)

	server := &http.Server{
		Addr:              ":" + port,
		Handler:           router,
		ReadHeaderTimeout: 10 * time.Second,
		ReadTimeout:       15 * time.Second,
		IdleTimeout:       60 * time.Second,
	}

	go func() {
		log.Printf("OpenTermius Gateway HTTP server listening on :%s", port)
		if err := server.ListenAndServe(); err != nil && err != http.ErrServerClosed {
			log.Fatalf("HTTP server failure: %v", err)
		}
	}()

	<-ctx.Done()
	log.Println("Shutting down server gracefully...")

	shutdownCtx, cancelShutdown := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancelShutdown()

	if err := server.Shutdown(shutdownCtx); err != nil {
		log.Fatalf("Server shutdown failed: %v", err)
	}
	log.Println("Server gracefully stopped.")
}

func getEnv(key, defaultVal string) string {
	if val := os.Getenv(key); val != "" {
		return val
	}
	return defaultVal
}

func runAutoMigrations(ctx context.Context, pool *pgxpool.Pool, dirs ...string) {
	for _, dir := range dirs {
		entries, err := os.ReadDir(dir)
		if err != nil {
			continue
		}
		var files []string
		for _, e := range entries {
			if !e.IsDir() && strings.HasSuffix(e.Name(), ".up.sql") {
				files = append(files, filepath.Join(dir, e.Name()))
			}
		}
		if len(files) == 0 {
			continue
		}
		sort.Strings(files)
		for _, f := range files {
			sqlBytes, err := os.ReadFile(f)
			if err != nil {
				log.Printf("Warning: failed to read migration %s: %v", f, err)
				continue
			}
			migCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
			_, execErr := pool.Exec(migCtx, string(sqlBytes))
			cancel()
			if execErr != nil {
				log.Printf("Warning: migration %s reported: %v", filepath.Base(f), execErr)
			}
		}
		log.Printf("Verified %d SQL schema migrations from %s", len(files), dir)
		return
	}
}

func loadEnvFile(paths ...string) {
	for _, p := range paths {
		data, err := os.ReadFile(p)
		if err != nil {
			continue
		}
		lines := strings.Split(string(data), "\n")
		for _, line := range lines {
			line = strings.TrimSpace(line)
			if line == "" || strings.HasPrefix(line, "#") {
				continue
			}
			parts := strings.SplitN(line, "=", 2)
			if len(parts) == 2 {
				k := strings.TrimSpace(parts[0])
				v := strings.TrimSpace(parts[1])
				if len(v) >= 2 && ((v[0] == '"' && v[len(v)-1] == '"') || (v[0] == '\'' && v[len(v)-1] == '\'')) {
					v = v[1 : len(v)-1]
				}
				if os.Getenv(k) == "" {
					_ = os.Setenv(k, v)
				}
			}
		}
	}
}
