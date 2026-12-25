select state, mode, doc, other from swaps t right join swapped v using (id, doc, other, state, mode)
