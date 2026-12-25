select v.*, 1 as one from (swapped v join swaps t on t.id = v.id)
