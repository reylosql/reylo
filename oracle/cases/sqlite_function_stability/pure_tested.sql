select fact from (select unhex(banner) as fact from settings) where fact is not null
