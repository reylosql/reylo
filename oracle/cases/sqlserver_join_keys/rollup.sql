select o.id, count(*) as n from ord o join account a on a.id = o.acct where o.id = :id group by rollup(o.id)
