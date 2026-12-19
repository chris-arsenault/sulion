data "aws_region" "current" {}

module "ctx" {
  source = "git::https://github.com/chris-arsenault/ahara-tf-patterns.git//modules/platform-context"
}

# Shared Ahara public PKCE web client (published by ahara-auth).
# Per-app access is enforced by the ALB jwt-validation rule and backend
# verifier against the `ahara_apps` claim.
data "aws_ssm_parameter" "web_client_id" {
  name = "/ahara-auth/web-client-id"
}

resource "random_password" "secret_broker_registration_token" {
  length           = 48
  special          = false
  override_special = ""
}

resource "random_password" "retrieval_token" {
  length           = 48
  special          = false
  override_special = ""
}

resource "random_password" "code_intel_token" {
  length           = 48
  special          = false
  override_special = ""
}

resource "aws_ssm_parameter" "cognito_client_id" {
  name  = "${local.ssm_prefix}/cognito/clients/${local.cognito_client_name}"
  type  = "String"
  value = local.web_client_id
}

resource "aws_ssm_parameter" "secret_broker_registration_token" {
  name  = "${local.ssm_prefix}/sulion/secret-broker-registration-token"
  type  = "SecureString"
  value = random_password.secret_broker_registration_token.result
}

resource "aws_ssm_parameter" "retrieval_token" {
  name  = "${local.ssm_prefix}/sulion/retrieval-token"
  type  = "SecureString"
  value = random_password.retrieval_token.result
}

resource "aws_ssm_parameter" "code_intel_token" {
  name  = "${local.ssm_prefix}/sulion/code-intel-token"
  type  = "SecureString"
  value = random_password.code_intel_token.result
}
