import { pb } from './pb';
export const list = () => pb.collection('posts').getList(1, 20, { filter: 'published = true && views > 10', expand: 'author' });
export const mine = (id: string) => pb.collection('posts').getFullList({ filter: 'author = @request.auth.id' });
export const one = (id: string) => pb.collection('posts').getOne(id);
export const add = (data: object) => pb.collection('posts').create(data);
export const live = () => pb.collection('posts').subscribe('*', () => {});
export const cover = (r: any) => pb.files.getURL(r, r.cover);
export const wrapped = () => pb.collection('comments')
  .getFirstListItem('post = "p1" && parent = ""');
export const picked = ['a', 'b'].filter((x) => x === 'a');
