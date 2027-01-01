data "aws_ssm_parameter" "trust_anchor_arn" {
  name = "/ahara/machines/trust-anchor-arn"
}

data "aws_ssm_parameter" "profile_arn" {
  name = "/ahara/machines/profile-arn"
}

data "aws_ssm_parameter" "entry_role_arn" {
  name = "/ahara/machines/entry-role-arn"
}

data "aws_ssm_parameter" "backend_role_arn" {
  name = "/ahara/machines/workloads/sulion/backend/role-arn"
}

data "aws_ssm_parameter" "broker_role_arn" {
  name = "/ahara/machines/workloads/sulion/broker/role-arn"
}

data "aws_ssm_parameter" "retrieval_role_arn" {
  name = "/ahara/machines/workloads/sulion/retrieval/role-arn"
}

data "aws_ssm_parameter" "cognito_issuer_url" {
  name = "/ahara/cognito/issuer-url"
}

data "aws_ssm_parameter" "cognito_client_id" {
  name = "/ahara/cognito/clients/sulion-app"
}

data "aws_ssm_parameter" "cognito_user_pool_id" {
  name = "/ahara/cognito/user-pool-id"
}

data "aws_ssm_parameter" "cognito_domain" {
  name = "/ahara/cognito/domain"
}

data "aws_ssm_parameter" "cognito_owner_subject" {
  name = "/ahara/cognito/owner-subject"
}

data "aws_ssm_parameter" "archive_bucket" {
  name = "/ahara/sulion/archive-bucket"
}

data "aws_ssm_parameter" "upload_bucket" {
  name = "/ahara/sulion/upload-bucket"
}

locals {
  enrollment_url = "https://trust.local.ahara.io:8443"
  image_registry = "ghcr.io/chris-arsenault/sulion"
}

resource "kubernetes_namespace_v1" "sulion" {
  metadata {
    name = "sulion"
    labels = {
      "app.kubernetes.io/managed-by" = "terraform"
      "app.kubernetes.io/part-of"    = "sulion"
    }
  }
}

# ── Secret Broker ────────────────────────────────────────────────────────────

resource "kubernetes_deployment_v1" "broker" {
  metadata {
    name      = "sulion-broker"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
    labels = {
      "app.kubernetes.io/name"    = "sulion-broker"
      "app.kubernetes.io/part-of" = "sulion"
    }
  }

  spec {
    replicas = 1

    strategy {
      type = "RollingUpdate"
      rolling_update {
        max_unavailable = 0
        max_surge       = 1
      }
    }

    selector {
      match_labels = {
        "app.kubernetes.io/name" = "sulion-broker"
      }
    }

    template {
      metadata {
        labels = {
          "app.kubernetes.io/name"    = "sulion-broker"
          "app.kubernetes.io/part-of" = "sulion"
        }
      }

      spec {
        priority_class_name = "sulion-critical"

        container {
          name              = "broker"
          image             = "${local.image_registry}/broker:${var.image_tag}"
          image_pull_policy = "Always"

          security_context {
            run_as_user                = 7322
            run_as_group               = 7322
            allow_privilege_escalation = false
          }

          port {
            name           = "http"
            container_port = 8081
            protocol       = "TCP"
          }

          env {
            name  = "AWS_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_DEFAULT_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_SDK_LOAD_CONFIG"
            value = "1"
          }
          env {
            name  = "SULION_SECRET_BROKER_LISTEN"
            value = "0.0.0.0:8081"
          }
          env {
            name  = "SULION_SECRET_BROKER_MASTER_KEY_PATH"
            value = "/var/lib/sulion-broker/master.key"
          }
          env {
            name  = "SULION_AUTH_ISSUER_URL"
            value = data.aws_ssm_parameter.cognito_issuer_url.value
          }
          env {
            name  = "SULION_AUTH_CLIENT_ID"
            value = data.aws_ssm_parameter.cognito_client_id.value
          }
          env {
            name  = "AWS_RA_BROKER_CERT_DIR"
            value = "/tmp/ahara-identity"
          }
          env {
            name  = "AWS_RA_BROKER_WORKLOAD_ID"
            value = "spiffe://ahara/sulion/broker"
          }
          env {
            name  = "AWS_RA_BROKER_ENROLLMENT_URL"
            value = local.enrollment_url
          }
          env {
            name  = "AWS_RA_BROKER_TRUST_ANCHOR_ARN"
            value = data.aws_ssm_parameter.trust_anchor_arn.value
          }
          env {
            name  = "AWS_RA_BROKER_PROFILE_ARN"
            value = data.aws_ssm_parameter.profile_arn.value
          }
          env {
            name  = "AWS_RA_BROKER_ENTRY_ROLE_ARN"
            value = data.aws_ssm_parameter.entry_role_arn.value
          }
          env {
            name  = "AWS_RA_BROKER_ROLE_ARN"
            value = data.aws_ssm_parameter.broker_role_arn.value
          }
          env {
            name  = "AWS_RA_BROKER_SECRET_SULION_SECRET_BROKER_DB_URL"
            value = "/ahara/truenas-db/sulion/broker/url"
          }
          env {
            name  = "AWS_RA_BROKER_SECRET_SULION_SECRET_BROKER_REGISTRATION_TOKEN"
            value = "/ahara/sulion/secret-broker-registration-token"
          }

          volume_mount {
            name       = "master-key"
            mount_path = "/var/lib/sulion-broker"
            read_only  = true
          }

          readiness_probe {
            http_get {
              path = "/health"
              port = 8081
            }
            initial_delay_seconds = 5
            period_seconds        = 10
            timeout_seconds       = 5
          }

          liveness_probe {
            http_get {
              path = "/health"
              port = 8081
            }
            initial_delay_seconds = 20
            period_seconds        = 30
            timeout_seconds       = 5
          }

          resources {
            requests = {
              cpu    = "50m"
              memory = "64Mi"
            }
            limits = {
              cpu    = "1000m"
              memory = "512Mi"
            }
          }
        }

        volume {
          name = "master-key"
          host_path {
            path = "/mnt/data/sulion"
            type = "Directory"
          }
        }
      }
    }
  }
}

resource "kubernetes_service_v1" "broker" {
  metadata {
    name      = "sulion-broker"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
  }

  spec {
    selector = {
      "app.kubernetes.io/name" = "sulion-broker"
    }

    port {
      name        = "http"
      port        = 8081
      target_port = 8081
    }
  }
}

# ── Semantic Retrieval ───────────────────────────────────────────────────────

resource "kubernetes_deployment_v1" "retrieval" {
  metadata {
    name      = "sulion-retrieval"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
    labels = {
      "app.kubernetes.io/name"    = "sulion-retrieval"
      "app.kubernetes.io/part-of" = "sulion"
    }
  }

  spec {
    replicas = 1

    strategy {
      type = "RollingUpdate"
      rolling_update {
        max_unavailable = 0
        max_surge       = 1
      }
    }

    selector {
      match_labels = {
        "app.kubernetes.io/name" = "sulion-retrieval"
      }
    }

    template {
      metadata {
        labels = {
          "app.kubernetes.io/name"    = "sulion-retrieval"
          "app.kubernetes.io/part-of" = "sulion"
        }
      }

      spec {
        priority_class_name = "sulion-critical"

        container {
          name              = "retrieval"
          image             = "${local.image_registry}/retrieval:${var.image_tag}"
          image_pull_policy = "Always"

          security_context {
            run_as_user                = 7323
            run_as_group               = 7323
            allow_privilege_escalation = false
          }

          port {
            name           = "http"
            container_port = 8083
            protocol       = "TCP"
          }

          env {
            name  = "AWS_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_DEFAULT_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_SDK_LOAD_CONFIG"
            value = "1"
          }
          env {
            name  = "SULION_RETRIEVAL_LISTEN"
            value = "0.0.0.0:8083"
          }
          env {
            name  = "AWS_RA_RETRIEVAL_CERT_DIR"
            value = "/tmp/ahara-identity"
          }
          env {
            name  = "AWS_RA_RETRIEVAL_WORKLOAD_ID"
            value = "spiffe://ahara/sulion/retrieval"
          }
          env {
            name  = "AWS_RA_RETRIEVAL_ENROLLMENT_URL"
            value = local.enrollment_url
          }
          env {
            name  = "AWS_RA_RETRIEVAL_TRUST_ANCHOR_ARN"
            value = data.aws_ssm_parameter.trust_anchor_arn.value
          }
          env {
            name  = "AWS_RA_RETRIEVAL_PROFILE_ARN"
            value = data.aws_ssm_parameter.profile_arn.value
          }
          env {
            name  = "AWS_RA_RETRIEVAL_ENTRY_ROLE_ARN"
            value = data.aws_ssm_parameter.entry_role_arn.value
          }
          env {
            name  = "AWS_RA_RETRIEVAL_ROLE_ARN"
            value = data.aws_ssm_parameter.retrieval_role_arn.value
          }
          env {
            name  = "AWS_RA_RETRIEVAL_SECRET_SULION_DB_URL"
            value = "/ahara/truenas-db/sulion/app/url"
          }
          env {
            name  = "AWS_RA_RETRIEVAL_SECRET_SULION_RETRIEVAL_TOKEN"
            value = "/ahara/sulion/retrieval-token"
          }
          env {
            name  = "SULION_RETRIEVAL_EMBEDDING_URL"
            value = "http://192.168.66.3:5361"
          }
          env {
            name  = "SULION_RETRIEVAL_EMBEDDING_MODEL"
            value = "nomic-ai/nomic-embed-text-v1.5"
          }
          env {
            name  = "SULION_RETRIEVAL_EMBEDDING_DIMENSIONS"
            value = "768"
          }
          env {
            name  = "SULION_RETRIEVAL_INDEX_SECONDS"
            value = "300"
          }

          readiness_probe {
            http_get {
              path = "/health"
              port = 8083
            }
            initial_delay_seconds = 5
            period_seconds        = 10
            timeout_seconds       = 5
          }

          liveness_probe {
            http_get {
              path = "/health"
              port = 8083
            }
            initial_delay_seconds = 20
            period_seconds        = 30
            timeout_seconds       = 5
          }

          resources {
            requests = {
              cpu    = "50m"
              memory = "128Mi"
            }
            limits = {
              cpu    = "2000m"
              memory = "1Gi"
            }
          }
        }
      }
    }
  }
}

resource "kubernetes_service_v1" "retrieval" {
  metadata {
    name      = "sulion-retrieval"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
  }

  spec {
    selector = {
      "app.kubernetes.io/name" = "sulion-retrieval"
    }

    port {
      name        = "http"
      port        = 8083
      target_port = 8083
    }
  }
}

# ── Control Plane Backend ────────────────────────────────────────────────────

resource "kubernetes_deployment_v1" "backend" {
  metadata {
    name      = "sulion-backend"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
    labels = {
      "app.kubernetes.io/name"    = "sulion-backend"
      "app.kubernetes.io/part-of" = "sulion"
    }
  }

  spec {
    replicas = 1

    strategy {
      type = "RollingUpdate"
      rolling_update {
        max_unavailable = 0
        max_surge       = 1
      }
    }

    selector {
      match_labels = {
        "app.kubernetes.io/name" = "sulion-backend"
      }
    }

    template {
      metadata {
        labels = {
          "app.kubernetes.io/name"    = "sulion-backend"
          "app.kubernetes.io/part-of" = "sulion"
        }
      }

      spec {
        priority_class_name = "sulion-critical"

        container {
          name              = "backend"
          image             = "${local.image_registry}/backend:${var.image_tag}"
          image_pull_policy = "Always"

          security_context {
            run_as_user                = 7321
            run_as_group               = 7321
            allow_privilege_escalation = false
          }

          port {
            name           = "http"
            container_port = 8080
            protocol       = "TCP"
          }

          port {
            name           = "node-tls"
            container_port = 8085
            protocol       = "TCP"
          }

          env {
            name  = "AWS_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_DEFAULT_REGION"
            value = "us-east-1"
          }
          env {
            name  = "AWS_SDK_LOAD_CONFIG"
            value = "1"
          }
          env {
            name  = "AWS_RA_BACKEND_CERT_DIR"
            value = "/tmp/ahara-identity"
          }
          env {
            name  = "AWS_RA_BACKEND_WORKLOAD_ID"
            value = "spiffe://ahara/sulion/backend"
          }
          env {
            name  = "AWS_RA_BACKEND_ENROLLMENT_URL"
            value = local.enrollment_url
          }
          env {
            name  = "AWS_RA_BACKEND_TRUST_ANCHOR_ARN"
            value = data.aws_ssm_parameter.trust_anchor_arn.value
          }
          env {
            name  = "AWS_RA_BACKEND_PROFILE_ARN"
            value = data.aws_ssm_parameter.profile_arn.value
          }
          env {
            name  = "AWS_RA_BACKEND_ENTRY_ROLE_ARN"
            value = data.aws_ssm_parameter.entry_role_arn.value
          }
          env {
            name  = "AWS_RA_BACKEND_ROLE_ARN"
            value = data.aws_ssm_parameter.backend_role_arn.value
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_DB_URL"
            value = "/ahara/truenas-db/sulion/app/url"
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_SECRET_BROKER_REGISTRATION_TOKEN"
            value = "/ahara/sulion/secret-broker-registration-token"
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_RETRIEVAL_TOKEN"
            value = "/ahara/sulion/retrieval-token"
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_CODE_INTEL_TOKEN"
            value = "/ahara/sulion/code-intel-token"
          }
          env {
            name  = "SULION_K3S_SERVER"
            value = "https://192.168.66.3:6443"
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_K3S_CA_DATA"
            value = "/ahara/sulion/k3s-ca-data"
          }
          env {
            name  = "AWS_RA_BACKEND_SECRET_SULION_K3S_TOKEN"
            value = "/ahara/sulion/k3s-readonly-token"
          }
          env {
            name  = "SULION_LISTEN"
            value = "0.0.0.0:8080"
          }
          env {
            name  = "SULION_DEPLOYMENT_ROLE"
            value = "control-plane"
          }
          env {
            name  = "SULION_NODE_TRANSPORT"
            value = "remote"
          }
          env {
            name  = "SULION_NODE_LAN_CIDR"
            value = "192.168.66.0/24"
          }
          env {
            name  = "SULION_NODE_LISTEN"
            value = "0.0.0.0:8085"
          }
          env {
            name  = "SULION_NODE_TLS_SAN"
            value = "192.168.66.3"
          }
          env {
            name  = "SULION_DOCKER_MODE"
            value = "none"
          }
          env {
            name  = "SULION_REPOS_ROOT"
            value = "/var/empty/sulion/repos"
          }
          env {
            name  = "SULION_WORKSPACES_ROOT"
            value = "/var/empty/sulion/workspaces"
          }
          env {
            name  = "SULION_CLAUDE_PROJECTS"
            value = "/var/empty/sulion/claude-projects"
          }
          env {
            name  = "SULION_CODEX_SESSIONS"
            value = "/var/empty/sulion/codex-sessions"
          }
          env {
            name  = "SULION_CORRELATE_SOCK"
            value = "/run/sulion/correlate.sock"
          }
          env {
            name  = "SULION_AUTH_ISSUER_URL"
            value = data.aws_ssm_parameter.cognito_issuer_url.value
          }
          env {
            name  = "SULION_AUTH_CLIENT_ID"
            value = data.aws_ssm_parameter.cognito_client_id.value
          }
          env {
            name  = "SULION_PLAN_MCP_URL"
            value = "https://sulion.services.ahara.io/mcp"
          }
          env {
            name  = "SULION_PLAN_MCP_AUTH_SERVER"
            value = "https://api.account.ahara.io"
          }
          env {
            name  = "SULION_PLAN_MCP_OWNER"
            value = data.aws_ssm_parameter.cognito_owner_subject.value
          }
          env {
            name  = "SULION_SECRET_BROKER_URL"
            value = "http://sulion-broker:8081"
          }
          env {
            name  = "SULION_RETRIEVAL_URL"
            value = "http://sulion-retrieval:8083"
          }
          env {
            name  = "SULION_CODE_INTEL_URL"
            value = ""
          }
          env {
            name  = "SULION_RUNNER_URL"
            value = ""
          }
          env {
            name  = "SULION_DEV_PORT_RANGE"
            value = "26000-26010"
          }
          env {
            name  = "SULION_ARCHIVE_BUCKET"
            value = data.aws_ssm_parameter.archive_bucket.value
          }
          env {
            name  = "SULION_UPLOAD_BUCKET"
            value = data.aws_ssm_parameter.upload_bucket.value
          }
          env {
            name  = "SULION_ARCHIVE_MIN_IDLE_DAYS"
            value = "30"
          }
          env {
            name  = "SULION_ARCHIVE_INTERVAL_DAYS"
            value = "14"
          }
          env {
            name  = "SULION_ARCHIVE_PURGE_AFTER_DAYS"
            value = "0"
          }
          env {
            name  = "SULION_ARCHIVE_PURGE_ENABLED"
            value = "1"
          }
          env {
            name  = "SULION_PG_DUMP"
            value = "/usr/pgsql-18/bin/pg_dump"
          }
          env {
            name  = "HOME"
            value = "/home/sulion"
          }

          readiness_probe {
            http_get {
              path = "/health"
              port = 8080
            }
            initial_delay_seconds = 10
            period_seconds        = 10
            timeout_seconds       = 5
          }

          liveness_probe {
            http_get {
              path = "/health"
              port = 8080
            }
            initial_delay_seconds = 30
            period_seconds        = 30
            timeout_seconds       = 5
          }

          resources {
            requests = {
              cpu    = "100m"
              memory = "256Mi"
            }
            limits = {
              cpu    = "2000m"
              memory = "2Gi"
            }
          }
        }
      }
    }
  }
}

resource "kubernetes_service_v1" "backend" {
  metadata {
    name      = "sulion-backend"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
  }

  spec {
    selector = {
      "app.kubernetes.io/name" = "sulion-backend"
    }

    port {
      name        = "http"
      port        = 8080
      target_port = 8080
    }
  }
}

# Dedicated LAN-only node control listener on :30081. externalTrafficPolicy=Local
# skips SNAT so SULION_NODE_LAN_CIDR (192.168.66.0/24) checks the real peer IP
# of sulion-enclave (192.168.66.4).
resource "kubernetes_service_v1" "node_control" {
  metadata {
    name      = "sulion-node-control"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
  }

  spec {
    type                    = "NodePort"
    external_traffic_policy = "Local"

    selector = {
      "app.kubernetes.io/name" = "sulion-backend"
    }

    port {
      name        = "node-tls"
      port        = 8085
      target_port = 8085
      node_port   = 30081
    }
  }
}

# ── Frontend Nginx Proxy ─────────────────────────────────────────────────────

resource "kubernetes_deployment_v1" "frontend" {
  metadata {
    name      = "sulion-frontend"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
    labels = {
      "app.kubernetes.io/name"    = "sulion-frontend"
      "app.kubernetes.io/part-of" = "sulion"
    }
  }

  spec {
    replicas = 1

    strategy {
      type = "RollingUpdate"
      rolling_update {
        max_unavailable = 0
        max_surge       = 1
      }
    }

    selector {
      match_labels = {
        "app.kubernetes.io/name" = "sulion-frontend"
      }
    }

    template {
      metadata {
        labels = {
          "app.kubernetes.io/name"    = "sulion-frontend"
          "app.kubernetes.io/part-of" = "sulion"
        }
      }

      spec {
        priority_class_name = "sulion-critical"

        container {
          name              = "frontend"
          image             = "${local.image_registry}/frontend:${var.image_tag}"
          image_pull_policy = "Always"

          port {
            name           = "http"
            container_port = 80
            protocol       = "TCP"
          }

          env {
            name  = "SULION_NGINX_RESOLVER"
            value = "10.245.0.10"
          }
          env {
            name  = "SULION_BACKEND_UPSTREAM"
            value = "sulion-backend.sulion.svc.cluster.local:8080"
          }
          env {
            name  = "SULION_BROKER_UPSTREAM"
            value = "sulion-broker.sulion.svc.cluster.local:8081"
          }
          env {
            name  = "SULION_COGNITO_USER_POOL_ID"
            value = data.aws_ssm_parameter.cognito_user_pool_id.value
          }
          env {
            name  = "SULION_COGNITO_CLIENT_ID"
            value = data.aws_ssm_parameter.cognito_client_id.value
          }
          env {
            name  = "SULION_COGNITO_DOMAIN"
            value = data.aws_ssm_parameter.cognito_domain.value
          }
          env {
            name  = "SULION_PUBLIC_UPLOAD_ORIGIN"
            value = "https://sulion.services.ahara.io"
          }
          env {
            name  = "AWS_REGION"
            value = "us-east-1"
          }
          env {
            name  = "SULION_UPLOAD_BUCKET"
            value = data.aws_ssm_parameter.upload_bucket.value
          }

          readiness_probe {
            http_get {
              path = "/"
              port = 80
            }
            initial_delay_seconds = 3
            period_seconds        = 10
            timeout_seconds       = 5
          }

          liveness_probe {
            http_get {
              path = "/"
              port = 80
            }
            initial_delay_seconds = 10
            period_seconds        = 30
            timeout_seconds       = 5
          }

          resources {
            requests = {
              cpu    = "25m"
              memory = "32Mi"
            }
            limits = {
              cpu    = "500m"
              memory = "128Mi"
            }
          }
        }
      }
    }
  }
}

resource "kubernetes_service_v1" "frontend" {
  metadata {
    name      = "sulion-frontend"
    namespace = kubernetes_namespace_v1.sulion.metadata[0].name
  }

  spec {
    type = "NodePort"

    selector = {
      "app.kubernetes.io/name" = "sulion-frontend"
    }

    port {
      name        = "http"
      port        = 80
      target_port = 80
      node_port   = 30080
    }
  }
}
