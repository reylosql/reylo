select u.id from users u where (u.tenant, u.slug) = (select v.tenant, v.slug from users v where v.id = u.id)
