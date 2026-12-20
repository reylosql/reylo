select id from rates ignore index (amount) where amount = cast(1 as double)
