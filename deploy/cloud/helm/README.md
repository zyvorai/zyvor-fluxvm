# Helm values examples (Haven, Kryton, cloud load balancers)

**Unverified examples.** None of these files was applied to a cluster. They were only parsed as YAML offline
(see `../README.md`, proof levels). Keys for the Haven and Kryton charts were read from the charts' `values.yaml`
(zyvor-haven `charts/haven`, zyvor-kryton `deploy/helm/kryton`); the load-balancer annotations are from memory of the
controller docs and must be checked.

These target a **managed cluster** (EKS, GKE, AKS) or any cluster with a cloud controller. The single-VM modules in
`../modules` run k3s without a cloud load balancer; there use a NodePort, an ssh tunnel, or `fluxctl studio publish`.

| File | Purpose |
|---|---|
| `ingress-nginx-aws-nlb.yaml`, `-gcp.yaml`, `-azure.yaml` | ingress-nginx behind the cloud load balancer, source-range allow-listed, internal by default |
| `cert-manager-clusterissuer.yaml` | Let's Encrypt staging ClusterIssuer (HTTP-01) |
| `kryton-values.yaml` | Kryton chart values: apikey auth from an existing Secret, TLS ingress |
| `haven-values.yaml`, `haven-ingress.yaml` | Haven idp enabled, plus the Ingress the chart does not ship |

Order: ingress-nginx, cert-manager, issuer, then Kryton / Haven. Replace every `example.com` and `203.0.113.0/24`.
