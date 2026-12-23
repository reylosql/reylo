select o.id, a.owner_id from ord o join account a on a.id = o.adj where o.id = :id
