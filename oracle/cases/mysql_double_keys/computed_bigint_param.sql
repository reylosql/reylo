select root_id, count(*) as n from (select coalesce(parent_id, id) as root_id from people) r where root_id = :root group by root_id
