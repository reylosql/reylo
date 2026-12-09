select id from users where (tenant, slug) = (select v.tenant, v.slug from users v where v.id = :id)
