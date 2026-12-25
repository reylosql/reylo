select v.*, t.state as own_state, t.doc as own from swaps t join swapped v on v.id = t.id
