select v.*, t.id as tid from swaps t right join swapped v using (id)
