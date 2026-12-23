select o.id, s.id as sibling from ord o join account a on a.id = o.acct join account s on s.parent = a.parent where o.id = :id
