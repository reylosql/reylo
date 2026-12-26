delete from replies where parent is not null and id = :id returning id, parent
