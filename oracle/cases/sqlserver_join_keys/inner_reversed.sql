select o.id, a.owner_id from ord o inner join account a on o.acct = a.id where :id = o.id
