output "user_data" {
  description = "cloud-init document (plain text, no secrets)."
  value       = local.user_data
  depends_on  = [terraform_data.checks]
}

output "tags" {
  description = "Tags (AWS/Azure style, key as written)."
  value       = local.tags
}

output "labels" {
  description = "Lower-case labels for GCP."
  value       = local.labels
}

output "studio_open" {
  description = "True when studio_allowed_cidrs is non-empty."
  value       = local.studio_open
}

output "studio_url_hint" {
  description = "Studio URL reachable through an ssh tunnel (used when the public port is closed)."
  value       = "http://127.0.0.1:7788/console/"
}
