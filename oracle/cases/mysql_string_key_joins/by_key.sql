select k.id, v.id as v from k join v on v.id = k.id where k.raw = :raw
