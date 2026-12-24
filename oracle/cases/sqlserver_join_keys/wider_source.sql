select o.id, a.owner_id from ord o join account a on a.id = o.wide where o.id = :id
