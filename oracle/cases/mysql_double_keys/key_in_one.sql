select id from rates ignore index (amount) where amount in (round('1', 2))
