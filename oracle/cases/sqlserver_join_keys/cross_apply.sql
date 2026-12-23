select o.id, a.id as account from ord o cross apply (select id from account a where a.parent = o.acct) a where o.id = :id
