terraform {
  required_version = ">= 1.12"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
    kubernetes = {
      source  = "hashicorp/kubernetes"
      version = "~> 2.36"
    }
  }
  backend "s3" {
    region       = "us-east-1"
    key          = "projects/sulion-k3s.tfstate"
    encrypt      = true
    use_lockfile = true
  }
}

provider "aws" {
  region = "us-east-1"
}

provider "kubernetes" {
  host                   = var.k3s_host
  cluster_ca_certificate = var.k3s_ca_cert
  token                  = var.k3s_token
}
