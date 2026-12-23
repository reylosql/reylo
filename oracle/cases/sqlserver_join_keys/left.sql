select o.id, a.owner_id from ord o left join account a on a.id = o.acct where o.id = :id
