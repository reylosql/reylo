select o.id, l.id as label from ord o join labels l on l.tenant = o.acct and l.slug = 'a' where o.id = :id
