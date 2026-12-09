select s.n, users.username, s.user_id from (select initiator_id as user_id, count(*)::bigint as n from interceptions group by rollup (initiator_id)) s join users on users.id = s.user_id
