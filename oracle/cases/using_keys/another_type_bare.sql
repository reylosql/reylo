select p.label, q.id from quotes q join prices p using (amount) where amount = :amount::float8
