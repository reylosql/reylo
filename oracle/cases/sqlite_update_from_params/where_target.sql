update accounts set balance = 0 from moves m where accounts.id = :id and m.amount > :min
