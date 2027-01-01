with kept as (update orders set details = :doc where id = :id returning id) update lists set tags = :doc where id in (select id from kept)
