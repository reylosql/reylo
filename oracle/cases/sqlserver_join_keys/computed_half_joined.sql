select o.id, l.id as label from ord o join labels l on l.tenant = o.acct where o.id = :id
