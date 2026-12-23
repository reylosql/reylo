select o.id, a.id as account from ord o join account a on a.parent = o.acct where o.id = :id
