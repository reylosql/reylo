select o.id, a.owner_id from ord o left outer join account a on a.id = o.acct and a.owner_id = 1 where o.id = :id
