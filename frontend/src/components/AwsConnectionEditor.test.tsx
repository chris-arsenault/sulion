import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import type { SecretMetadata } from "../api/types";
import { SecretsTab } from "./SecretsTab";

const url = "https://identitycenter.amazonaws.com/ssoins-example";
const verification = "https://example.awsapps.com/start/#/device?user_code=ABCD-EFGH";
const keys = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN"];
const bundle: SecretMetadata = {
  id: "work-aws",
  description: "Work",
  scope: "global",
  repo: null,
  updated_at: "2027-01-01T10:00:00Z",
  env_keys: keys,
};
const connected: SecretMetadata = {
  ...bundle,
  aws: {
    account_id: "123456789012",
    account_name: "Work",
    role_name: "Developer",
    status: "connected",
    region: "us-east-1",
    credentials_expire_at: 1900000000,
  },
};

function fixture(initial?: SecretMetadata) {
  let secret = initial;
  const requests: { path: string; body: unknown }[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (path: string, init: RequestInit) => {
      const body = init.body && JSON.parse(String(init.body));
      requests.push({ path, body });
      switch (path) {
        case "/broker/v1/secrets":
          return Response.json(secret ? [secret] : []);
        case "/broker/v1/secrets/work-aws":
          if (init.method === "PUT") break;
          return Response.json({
            aws_version: secret?.aws && secret.updated_at,
            description: "Work",
            scope: "global",
            repo: null,
            env: Object.fromEntries((secret?.env_keys ?? keys).map((key) => [key, ""])),
          });
        case "/broker/v1/aws/start":
          return Response.json({
            attempt: "attempt",
            interval: 0.04,
            user_code: "ABCD-EFGH",
            url: verification,
            expires_in: 300,
          });
        case "/broker/v1/aws/poll":
          if (secret?.aws) {
            secret = connected;
            return Response.json({ status: "reauthenticated" });
          }
          return Response.json({
            status: "select",
            accounts: [
              { id: "111111111111", name: "Other" },
              { id: "123456789012", name: "Work" },
            ],
          });
        case "/broker/v1/aws/roles":
          return Response.json(["Developer", "Reader"]);
        case "/broker/v1/aws/finish":
          secret = connected;
          break;
        case "/broker/v1/aws/work-aws/disconnect":
          secret = {
            ...connected,
            aws: { ...connected.aws!, status: "disconnected", credentials_expire_at: null },
          };
          break;
        case "/broker/v1/aws/cancel":
          break;
        default:
          throw new Error(path);
      }
      return new Response(null, { status: 204 });
    }),
  );
  render(<SecretsTab />);
  return requests;
}

afterEach(() => vi.unstubAllGlobals());

it("opens AWS, lists assigned roles and connects a new bundle without pasting keys", async () => {
  const replace = vi.fn();
  const tab = { location: { replace }, opener: window as Window | null };
  vi.stubGlobal(
    "open",
    vi.fn(() => tab),
  );
  const requests = fixture();
  const user = userEvent.setup();
  await screen.findByText("No secrets yet.");
  await user.click(screen.getByRole("button", { name: "Connect AWS" }));
  await user.type(screen.getByLabelText("Bundle ID"), "work-aws");
  await user.type(screen.getByLabelText("SSO start URL"), url);
  await user.click(screen.getByText("Sign in with AWS"));
  await screen.findByText("ABCD-EFGH");
  expect(tab.opener).toBeNull();
  expect(replace).toHaveBeenCalledWith(verification);
  await user.selectOptions(await screen.findByLabelText("AWS account"), "123456789012");
  await user.selectOptions(
    await screen.findByLabelText("Role"),
    await screen.findByText("Developer"),
  );
  await user.click(screen.getByText("Connect role"));
  await screen.findByText("Connected");
  expect(requests).toContainEqual({
    path: "/broker/v1/aws/start",
    body: { id: "work-aws", start_url: url, region: "us-east-1" },
  });
  expect(requests).toContainEqual({
    path: "/broker/v1/aws/finish",
    body: { attempt: "attempt", account_id: "123456789012", role_name: "Developer" },
  });
  expect(screen.queryByText("Save")).toBeNull();
  expect(screen.queryByLabelText("SSO start URL")).toBeNull();
});

it("preserves the old bundle when conversion is cancelled and offers a link if popups are blocked", async () => {
  vi.stubGlobal(
    "open",
    vi.fn(() => null),
  );
  const requests = fixture(bundle);
  const user = userEvent.setup();
  await user.click(await screen.findByText("Manage with AWS SSO"));
  await screen.findByText(/Existing grants will use/);
  await user.type(screen.getByLabelText("SSO start URL"), url);
  await user.click(screen.getByText("Sign in with AWS"));
  expect((await screen.findByRole("link")).getAttribute("href")).toBe(verification);
  await user.click(screen.getByText("Cancel sign-in"));
  await waitFor(() =>
    expect(requests).toContainEqual({
      path: "/broker/v1/aws/cancel",
      body: { attempt: "attempt" },
    }),
  );
  expect(requests).toContainEqual({
    path: "/broker/v1/aws/start",
    body: { id: "work-aws", updated_at: bundle.updated_at, start_url: url, region: "us-east-1" },
  });
  await user.click(screen.getByText("Cancel"));
  await screen.findByLabelText("Value for AWS_SESSION_TOKEN");
});

it("reauthenticates a pinned role without setup and confirms revoking grants", async () => {
  vi.stubGlobal(
    "open",
    vi.fn(() => null),
  );
  const requests = fixture({ ...connected, aws: { ...connected.aws!, status: "reauthenticate" } });
  const user = userEvent.setup();
  await user.click(await screen.findByText("Reauthenticate"));
  await screen.findByText("AWS sign-in renewed");
  expect(requests).toContainEqual({
    path: "/broker/v1/aws/start",
    body: { id: "work-aws", updated_at: bundle.updated_at },
  });
  expect(requests.some(({ path }) => path.endsWith("/roles"))).toBe(false);
  await user.click(screen.getByText("Disconnect"));
  await screen.findByText(/revoke all grants/);
  await user.click(screen.getByText("Confirm disconnect"));
  await screen.findByText("Disconnected and revoked all grants");
  expect(screen.queryByLabelText("Every-terminal programs")).toBeNull();
});

it("edits additional variables without posting managed keys", async () => {
  const requests = fixture({ ...connected, env_keys: [...keys, "AWS_REGION"] });
  const user = userEvent.setup();
  await user.click(await screen.findByText("Edit metadata and additional variables"));
  await user.type(await screen.findByLabelText("Value for AWS_REGION"), "us-west-2");
  expect(screen.queryByLabelText("Value for AWS_SESSION_TOKEN")).toBeNull();
  await user.click(screen.getByText("Save"));
  await screen.findByText("Saved work-aws");
  expect(requests).toContainEqual({
    path: "/broker/v1/secrets/work-aws",
    body: {
      aws_version: connected.updated_at,
      description: "Work",
      scope: "global",
      repo: null,
      env: { AWS_REGION: "us-west-2" },
    },
  });
  await screen.findByText("Connected");
});
