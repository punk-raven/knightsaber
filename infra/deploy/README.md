# Deploy to Oracle Cloud

One small ARM VM (1 OCPU, 4 GB, 50 GB disk) that runs the server, Postgres and Caddy, which adds HTTPS. It gets its own compartment and network, so nothing else in the account is touched.

## Cost

| Item | Price | This VM |
|---|---|---|
| Compute | [A free monthly allowance for the whole account](https://docs.oracle.com/en-us/iaas/Content/FreeTier/freetier_topic-Always_Free_Resources.htm), then [$0.01 per OCPU hour and $0.0015 per GB hour](https://apexapps.oracle.com/pls/apex/cetools/api/v1/products/?currencyCode=USD) | Free, or at most $11.90 a month when other VMs use up the allowance |
| Disk | 200 GB free for the whole account, then $0.0425 per GB a month | Free, or $2.13 a month |

Before tax. Models are billed by their providers.

## First time

Needs `tofu` 1.12 or newer, `oci`, `jq`, Docker, an SSH key, and a filled-in `.env` in the repository root ([settings](../../README.md#host-it-yourself)). If the key has a passphrase, run `ssh-add` first.

`.env` must have `ALLOWED_ACCOUNTS`, `ADMIN_PASSWORD`, `GITHUB_CLIENT_ID`, `GITHUB_PRIVATE_KEY_PATH`, `GITHUB_WEBHOOK_SECRET` and one model key. Addresses in it, such as `DATABASE_URL`, are not used on the VM.

```sh
cd infra/deploy

# 1. Sign in to Oracle. The session lasts an hour.
oci session authenticate --profile-name DEFAULT --region ap-mumbai-1

# 2. Your values. Git ignores this file.
cat > owner.auto.tfvars <<END
hostname         = "reviews.example.com"
ssh_allowed_cidr = "$(curl -4fsS https://checkip.amazonaws.com)/32"
tenancy_ocid     = "$(oci iam availability-domain list --auth security_token --query 'data[0]."compartment-id"' --raw-output)"
END

# 3. Create the VM. Read the plan first: it must say 9 to add, 0 to change, 0 to destroy.
tofu init
tofu plan -out=server.tfplan
tofu apply server.tfplan
```

4. Add a DNS record: type `A`, your host name, the `public_ip` that step 3 printed. At Cloudflare choose **DNS only** (grey cloud). Otherwise the certificate cannot be issued.
5. Run `./deploy.sh`. It waits for the VM, builds the image on this machine, copies it over SSH and starts it.
6. In the GitHub App, set the webhook URL to `https://<your host>/webhooks/github`, with the secret from `.env`.
7. Open `https://<your host>` and sign in. The server starts in Silent mode and posts nothing until you change that.

Keep `terraform.tfstate`. It is the only record of what was created. It holds no secrets.

## Every day

| Task | Command |
|---|---|
| Update, or apply a changed `.env` | `./deploy.sh` |
| Go back one release | `./deploy.sh --rollback` |
| Logs | `./vm.sh sudo docker compose -p knightsaber logs --tail 200 server` |
| Shell on the VM | `./vm.sh` |
| Make a backup and copy it here | `./backup.sh` |
| List the backups on the VM, copy one | `./backup.sh --list`, `./backup.sh <name>` |
| Restore | `./restore.sh <file or name>` |

- **Update:** if the new release is not healthy within 2 minutes, the previous one is started again. If the new one had already changed the tables, the database from just before the update comes back too.
- **Go back:** if the tables have changed since, the command stops and explains. `--restore-database` then also returns to the data from before that update, and everything saved later is lost.
- **Backup:** every night at 20:30 UTC, kept for 7 days in `/var/backups/knightsaber`. They are on the same disk as the database, so copy one to this machine now and then.
- **Restore:** the backup is loaded next to the live database and swapped in only when it is complete. What it replaces is saved as a `before-restore` backup.
- **Your address changed:** update `ssh_allowed_cidr` in `owner.auto.tfvars`, then `tofu apply`.
- **Automatic updates:** Ubuntu installs security fixes by itself and restarts at 21:30 UTC when one needs it. Docker, Postgres and Caddy stay at the versions in `cloud-init.yaml` and `vm/compose.yaml`. Raise them there. Docker on a running VM is updated with `./vm.sh`, because `cloud-init.yaml` is only read when a VM is created.

## Replace the VM

The address stays, the data does not, so copy a backup first.

```sh
./backup.sh
tofu apply -var allow_destroy=true -target=oci_core_instance.server
tofu apply -var allow_destroy=true -replace=oci_core_instance.server
tofu apply
rm .known_hosts
./deploy.sh
./restore.sh backups/<name>
```

The first `apply` lifts the protection, the third puts it back.

## Destroy

`tofu destroy` refuses, because the VM, its disk and its address are protected. `./destroy.sh` asks, deletes everything including the backups on the VM, and then checks with Oracle that nothing is left. Also remove the DNS record and the webhook.

## How it is protected

- The internet reaches ports 80 and 443. SSH is open to one address only, with a key. Both the cloud network and the VM enforce the ports. Oracle's own firewall rules on the VM stay in place.
- Caddy passes on only the paths the server has, refuses webhooks over 25 MB, and replaces any `X-Forwarded-For` that a client sends.
- Postgres is on a network without a way in or out. Only the server is on it too. Its password is made on the VM and never leaves it.
- Settings and the App's key travel over SSH and are stored in files that only root and the server can read. They are not in cloud-init, in OpenTofu's state or in command arguments. Someone with root on the VM can read them.
- All three containers run without root, with a read-only file system, and cannot reach Oracle's metadata service.
