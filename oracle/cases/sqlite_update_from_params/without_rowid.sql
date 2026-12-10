update pairs set v = m.amount * :factor from moves m where m.account_id = pairs.a and pairs.b = :b
