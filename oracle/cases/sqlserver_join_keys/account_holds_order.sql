select o.id, a.owner_id from ord o join account a on o.id = a.id where a.id = :id
