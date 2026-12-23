select o.id, w.account from ord o join owners w on w.id = o.acct where o.id = :id
