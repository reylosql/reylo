select id from users where (tenant, slug) in (select v.tenant, v.slug from users v where v.name = :name)
