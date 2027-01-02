insert into steps (id, a, b, c, d) values (:id, :first, 1, 1, 1) on duplicate key update a = :a, b = a, c = :c
