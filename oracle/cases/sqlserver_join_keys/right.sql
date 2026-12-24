select o.id, a.owner_id from ord o right join account a on a.id = o.acct where o.id = :id
