select fact from (select strftime('%f', 'now', shift) as fact from settings) where fact is not null
