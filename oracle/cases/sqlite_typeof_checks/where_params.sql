select id from jobs where id = :id or parent in (:parent) or run_at <= :now or price > :price
