select o.id, d.id as dis from ord o join dis d on d.k = o.acct where o.id = :id
