export interface AuthRuntimeConfig {
  cognitoUserPoolId: string;
  cognitoClientId: string;
  // Hostname of the pool's managed login pages.
  cognitoDomain: string | null;
}

declare global {
  interface Window {
    __APP_CONFIG__?: {
      cognitoUserPoolId?: string;
      cognitoClientId?: string;
      cognitoDomain?: string;
      publicUploadOrigin?: string;
    };
  }
}

export function getAuthRuntimeConfig(): AuthRuntimeConfig | null {
  const raw = window.__APP_CONFIG__;
  if (!raw?.cognitoUserPoolId || !raw?.cognitoClientId) return null;
  return {
    cognitoUserPoolId: raw.cognitoUserPoolId,
    cognitoClientId: raw.cognitoClientId,
    cognitoDomain: raw.cognitoDomain || null,
  };
}
