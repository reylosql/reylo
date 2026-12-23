select o.id, p.owner_id from ord o left join account a on a.id = o.acct left join account p on p.id = a.parent where o.id = :id
