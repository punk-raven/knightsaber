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

`.env` must have `ALLOWED_ACCOUNTS`, `ADMIN_PASSWORD`, `GITHUB_CLIENT_ID`, `GITHUB_PRIVATE_KEY_PATH`, `GITHUB_WEBHOOK_SECRET` and one model key. The other settings are sent too, except `DATABASE_URL`, `LISTEN_ADDR` and `TRUSTED_PROXIES`, which the VM sets itself. The address of an own model server must be one that the VM can reach. A relative `GITHUB_PRIVATE_KEY_PATH` starts at the folder of the `.env`.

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

## Move an existing server here

**Never let two servers with the same GitHub App run together.** Both would review the same pull requests, pay for them and comment twice. A server that starts with an empty database also reviews again what the old one has done, so the data comes first:

1. Do steps 1 to 3 from above. Use the `.env` of the old server, above all the same `KNIGHTSABER_SECRET_KEY`. Without it, the keys saved in the panel cannot be read. Set `PUBLIC_URL` to the new address.
2. Stop the old server, but not its database, and save the data. On the old machine, in the folder of its `compose.yaml`:

   ```sh
   docker compose stop server
   docker compose exec -T postgres pg_dump -U reviewer -Fc reviewer > knightsaber.dump
   ```
3. Do step 4 from above, so that the name leads to the VM.
4. Run `./deploy.sh --database knightsaber.dump`. It loads the data and only then starts the server. If that fails, the server stays off, and the same command can be run again.
5. Do steps 6 and 7 from above. Keep the old server off. To go back to it, stop the new one first: `./vm.sh sudo docker compose -p knightsaber stop server`.

Pull requests that change in between are found by the search that runs at every start.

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
- The panel is open to the internet behind one password. The server alone decides what needs the sign-in, and a test calls every route without one. `ADMIN_PASSWORD` must be a random one: `openssl rand -hex 16`.
- Caddy refuses webhooks over 25 MB, everything else over 256 KiB, and requests that arrive too slowly. It replaces any `X-Forwarded-For` that a client sends and tells browsers to use only HTTPS.
- Postgres is on a network without a way in or out. Only the server is on it too. Its password is made on the VM and never leaves it.
- Settings and the App's key travel over SSH and are stored in files that only root and the server can read. They are not in cloud-init, in OpenTofu's state or in command arguments. Someone with root on the VM can read them.
- All three containers run without root, with a read-only file system, and cannot reach Oracle's metadata service.
