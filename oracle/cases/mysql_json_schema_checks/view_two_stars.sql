select v.*, m.*, 1 as one from swaps t join swapped v on v.id = t.id join marks m on m.owner = t.id
