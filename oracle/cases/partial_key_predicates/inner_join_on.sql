select a.id from agent a join ext e on e.id = a.default_extension_id where e.number = :n::text
