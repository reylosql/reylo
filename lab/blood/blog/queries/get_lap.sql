select id, extract(epoch from lap)::int as lap, paid, price, span, to_json(gear) as gear from laps where id = :id
