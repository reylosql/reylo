select o.id, p.owner_id from account a join ord o on o.acct = a.id left join account p on p.id = a.parent where o.id = :id
