select id from rates ignore index (amount) where (amount, 1) = (abs('1'), 1)
