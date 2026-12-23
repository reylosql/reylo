select ord.id, account.owner_id from ord join account on account.id = ord.acct where ord.id = :id
