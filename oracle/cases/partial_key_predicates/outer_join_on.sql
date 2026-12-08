select a.id from ext e left join agent a on e.id = a.default_extension_id where e.number = :n::text
