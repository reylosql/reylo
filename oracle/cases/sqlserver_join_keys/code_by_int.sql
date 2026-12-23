select o.id, a.owner_id from ord o join account a on a.code = o.num where o.id = :id
