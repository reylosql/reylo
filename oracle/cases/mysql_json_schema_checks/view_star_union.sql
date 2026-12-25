select v.*, t.id as tid from swaps t join swapped v on v.id = t.id union all select v.*, t.id as tid from swaps t join swapped v on v.id = t.id
