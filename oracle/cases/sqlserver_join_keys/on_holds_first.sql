select o.id, a.owner_id from ord o join account a on a.id = o.acct and o.id = :id
