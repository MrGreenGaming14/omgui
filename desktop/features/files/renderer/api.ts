import type {ReactNode} from 'react';

export interface ProjectFileLinkProps {
  session: string;
  path: string[];
  children: ReactNode;
}
