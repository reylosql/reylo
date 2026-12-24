select o.id, a.id as account from ord o left join account a on a.parent = o.acct where o.id = :id and a.owner_id = :owner
