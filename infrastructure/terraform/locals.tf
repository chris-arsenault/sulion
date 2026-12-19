locals {
  prefix                = "sulion"
  cognito_client_name   = "sulion-app"
  auth_trigger_app_name = "sulion"
  ssm_prefix            = "/ahara"
  public_hostname       = "sulion.services.ahara.io"
  web_client_id         = nonsensitive(data.aws_ssm_parameter.web_client_id.value)
}
