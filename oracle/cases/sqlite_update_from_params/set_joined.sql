update accounts set balance = m.amount + :delta from moves m where m.account_id = accounts.id
