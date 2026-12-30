insert into copies (id, big) select id, big from counts where id = :id on duplicate key update big = :big
