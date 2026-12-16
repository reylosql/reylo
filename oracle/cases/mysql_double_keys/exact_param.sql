select id from rates ignore index (amount) where amount = :amount
