variable "k3s_host" {
  description = "K3s apiserver URL (loopback SSM tunnel during CI deploy)."
  type        = string
}

variable "k3s_ca_cert" {
  description = "PEM-encoded K3s cluster CA certificate."
  type        = string
}

variable "k3s_token" {
  description = "Bearer token for the K3s deployer ServiceAccount."
  type        = string
  sensitive   = true
}

variable "image_tag" {
  description = "Container image tag built and pushed by CI."
  type        = string
  default     = "latest"
}
