update steps set a = :a, b = steps.a, c = :c, d = coalesce(c, 0) where id = :id
