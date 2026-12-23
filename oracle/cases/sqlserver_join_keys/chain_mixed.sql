select o.id, p.owner_id from ord o join account a on a.id = o.acct left join account p on p.id = o.grp where o.id = :id
