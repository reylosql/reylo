update t set n = 1 where note = :note and at is not null returning note, at, n
