select min(placed) as first, max(note) as note from orders having count(*) > 0 or count_big(note) >= 1
