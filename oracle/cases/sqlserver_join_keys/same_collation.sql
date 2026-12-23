select o.id, a.owner_id from ord o join account a on a.code = o.tag where o.id = :id
