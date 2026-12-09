update accounts set balance = balance + m.amount from moves m where m.account_id = accounts.id and m.tag = :tag
