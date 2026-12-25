select * from swaps where id in (select v.id from swapped v where v.n = :n)
