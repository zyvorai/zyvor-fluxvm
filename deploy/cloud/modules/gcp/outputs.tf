output "public_ip" {
  description = "Static external IP of the host."
  value       = google_compute_address.this.address
}

output "ssh_command" {
  description = "ssh command (needs your private key and an ssh_allowed_cidrs entry for your address)."
  value       = "ssh ${var.admin_user}@${google_compute_address.this.address}"
}

output "studio_url" {
  description = "Public HTTPS URL when studio_allowed_cidrs is set (you must still publish it on the host), otherwise the tunnel recipe."
  value       = module.common.studio_open ? "https://${google_compute_address.this.address}:${var.studio_port}/console/" : "closed: ssh -N -L 7788:127.0.0.1:7788 ${var.admin_user}@${google_compute_address.this.address}  then  ${module.common.studio_url_hint}"
}

output "kubeconfig_hint" {
  description = "How to fetch the kubeconfig (only when enable_k3s_kairon = true)."
  value       = var.enable_k3s_kairon ? "ssh ${var.admin_user}@${google_compute_address.this.address} 'sudo cat /etc/rancher/k3s/k3s.yaml' > k3s.yaml; ssh -N -L 6443:127.0.0.1:6443 ${var.admin_user}@${google_compute_address.this.address}; KUBECONFIG=./k3s.yaml kubectl get nodes   (6443 is not opened in the firewall)" : "k3s not enabled"
}

output "bootstrap_status_hint" {
  value = "ssh ${var.admin_user}@${google_compute_address.this.address} 'ls /var/lib/zyvor; sudo tail -n 50 /var/log/zyvor-bootstrap.log'"
}
