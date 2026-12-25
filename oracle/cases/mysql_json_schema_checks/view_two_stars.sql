select v.*, d.*, 1 as one from swaps t join swapped v on v.id = t.id join docs d on d.id = t.id
