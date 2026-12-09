select id from users where (tenant, slug) in ((:tenant, :slug))
