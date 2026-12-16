select id from rates ignore index (amount) where amount = abs(-1) + 1 div 1 - round(1, 1e0)
