select id from counts where big * :factor::int > :least::bigint and :tiny::tinyint + :small::smallint unsigned < :whole::unsigned limit :n::int
