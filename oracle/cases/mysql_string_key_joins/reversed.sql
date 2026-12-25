select v.id, k.id as k from k join v on v.raw = k.raw where v.id = :id
