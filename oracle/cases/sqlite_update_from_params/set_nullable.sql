update accounts set name = :name from moves m where m.account_id = accounts.id and m.tag = :tag
