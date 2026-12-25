select * from swapped v left join swaps t using (id, doc, other, state, mode)
