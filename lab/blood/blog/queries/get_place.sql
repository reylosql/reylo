select id, to_json(home) as home, to_json(others[1]) as other, cardinality(others) as count, open, seats, days from places where id = :id
