import rss from "@astrojs/rss";
import type { APIContext } from "astro";
import { getPublishedPosts } from "../lib/blog";
import { BLOG_DESCRIPTION } from "../lib/site";

// Sources the same published, newest-first posts as the blog index.
export async function GET(context: APIContext) {
  const posts = await getPublishedPosts();
  const site = context.site ?? new URL("https://getdux.app");

  return rss({
    title: "dux blog",
    description: BLOG_DESCRIPTION,
    site,
    items: posts.map((post) => ({
      title: post.data.title,
      description: post.data.description,
      pubDate: post.data.pubDate,
      link: `/blog/${post.id}`,
    })),
    customData: "<language>en-us</language>",
  });
}
