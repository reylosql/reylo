with kept as (update orders set status = :status where id = :id returning id) insert into archive (status) select :status where not exists (select 1 from kept)
