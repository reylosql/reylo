select id from counts where big + 1 = :next or whole * 2 > :double order by id limit :n offset :skip
