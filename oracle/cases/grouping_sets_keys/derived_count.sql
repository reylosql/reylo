select s.n from (select initiator_id as user_id, count(*)::bigint as n from interceptions group by rollup (initiator_id)) s
