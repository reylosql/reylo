select r.id from one o left join (one p join rates r ignore index (amount) on r.amount = 1e0) on p.id = o.id where o.id = 1
