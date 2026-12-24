select e.note, a.age from aged a join events e on e.id = a.id where a.id = :id
