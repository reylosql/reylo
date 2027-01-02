update steps set b = coalesce(a, 0), a = :a where id = :id
