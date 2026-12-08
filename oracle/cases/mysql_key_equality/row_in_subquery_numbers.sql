select v from pairs where (a, b) in (select p.a, p.b from pairs p where p.a = :a and p.b = :b)
