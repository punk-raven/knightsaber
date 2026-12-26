output "public_ip" {
  value = oci_core_public_ip.server.ip_address
}

output "hostname" {
  value = var.hostname
}

output "ssh_private_key_path" {
  value = trimsuffix(pathexpand(var.ssh_public_key_path), ".pub")
}
