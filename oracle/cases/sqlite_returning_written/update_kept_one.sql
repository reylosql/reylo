update t set n = 1 where id = :id and note = :note and at is not null returning note, at, n
