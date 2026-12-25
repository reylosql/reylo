select v.id, k.id as k from k right join v on k.raw = v.raw where v.id = :id
