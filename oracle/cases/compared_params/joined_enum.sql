select p.id from tickets p join tickets q on q.id = p.id and q.status = :s
