select p.id from payments p join payments q on q.id = p.id and q.status = :s
